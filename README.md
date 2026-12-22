# nungeum

[한국어](README_KO.md) · [Releases](https://github.com/jongsu-king/nungeum/releases) · [Changelog](CHANGELOG.md)

[![CI](https://github.com/jongsu-king/nungeum/actions/workflows/ci.yml/badge.svg)](https://github.com/jongsu-king/nungeum/actions/workflows/ci.yml)

Scientific graphs and curve fitting for AI agents. Send a JSON request, get a JSON report and a figure (PNG, SVG, PDF). One executable, used from the command line or as an MCP server.

The name is Korean for the marks on a ruler or an axis (눈금).

![Example with four panels](docs/panels.png)

*Drawn from [examples/panels.json](examples/panels.json). All example data is synthetic.*

**Contents:** [Why](#why) · [Install](#install) · [First steps](#first-steps) · [MCP server](#mcp-server) · [Reading files](#reading-files) · [Figures](#figures) · [Fitting](#fitting) · [Peaks, areas and single values](#peaks-areas-and-single-values) · [Data steps](#data-steps) · [Reports and errors](#reports-and-errors) · [Accuracy](#accuracy) · [Limits](#limits) · [Development](#development)

## Why

An agent that writes plotting code often cannot see that a legend covers a peak, that a unit is missing, or that a fit ran to a meaningless answer. nungeum is built around that:

- **Figures are also described in words.** The report gives axis ranges, ticks, point counts and fit results, and `diagnostics` flags overlapping or cut-off text, a legend on top of data, a line drawn across missing data, and more.
- **Bad requests fail loudly.** An unknown option is an error that says where it is and suggests the likely name.
- **Fits come with reasons for doubt.** Standard errors, convergence, parameter correlation and residual randomness are checked and listed in `warnings`.
- **Source data is safe.** `fit` and `transform` never overwrite the file they read, and reports carry its SHA-256.
- **Defaults suit a journal column.** 85 mm wide, 7 pt sans-serif, 300 dpi, a colorblind-safe palette.

## Install

Download the archive for your system from [Releases](https://github.com/jongsu-king/nungeum/releases) and unpack it. Nothing else is needed except at least one font on the system.

| System | File name ends with |
|---|---|
| macOS, Apple silicon | `aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `x86_64-apple-darwin.tar.gz` |
| Windows 64-bit | `x86_64-pc-windows-msvc.zip` |
| Linux 64-bit | `x86_64-unknown-linux-musl.tar.gz` |

The programs are not code-signed. On macOS, clear the download flag:

```bash
xattr -d com.apple.quarantine nungeum
```

On Windows, SmartScreen may ask for confirmation. `SHA256SUMS.txt` in each release has the checksums.

To build from source with a recent stable Rust toolchain:

```bash
cargo build --release
```

The executable is then `target/release/nungeum`.

## First steps

The commands below run in the folder that holds `examples`, with `nungeum` on the `PATH`.

**1. Look at the file.**

```bash
nungeum inspect examples/decay.csv
```

The answer lists each column with its unit, range and ordering, the suggested x column, how the file was read, and the first and last rows.

**2. Draw it.** This is [examples/decay.json](examples/decay.json):

```json
{
  "data": "decay.csv",
  "y": "PL intensity (a.u.)",
  "series": [
    {
      "type": "scatter", "x": "Time", "y": "PL", "yerr": "err", "label": "Film",
      "fit": {"model": "exp_decay", "annotate": true}
    }
  ],
  "output": ["out/decay.png", "out/decay.pdf"]
}
```

```bash
nungeum plot examples/decay.json
```

**3. Read `ok` and `diagnostics`** in the answer. `"ok": true` means nothing needs fixing.

### Commands

| Command | Purpose |
|---|---|
| `inspect FILE` | Columns, units, ranges, first and last rows |
| `plot REQUEST` | Draw a figure. `-o FILE` overrides `output` |
| `fit REQUEST` | Fit a model to data |
| `peaks REQUEST` | Find peaks or valleys |
| `integrate REQUEST` | Areas over x intervals |
| `values REQUEST` | y at given x, and x where y reaches a value |
| `transform REQUEST` | Apply data steps, save CSV |
| `models [MODEL]` | List fit models, or the parameters of one |
| `schema COMMAND` | JSON Schema of a request |
| `guide` | Short guide written for agents |
| `mcp` | MCP server on standard input and output |

`REQUEST` is a JSON file, inline JSON starting with `{`, or `-` for standard input. Relative paths inside a request file start from its folder. `--compact` prints JSON on one line.

## MCP server

Add nungeum to the configuration of any MCP client that starts local servers:

```json
{"mcpServers": {"nungeum": {"command": "/path/to/nungeum", "args": ["mcp"]}}}
```

The tools are `inspect`, `plot`, `fit`, `peaks`, `integrate`, `values`, `transform`, `models` and `guide`. They take the same JSON as the command line. `plot` and `fit` also return a preview image. Use absolute file paths, because the working folder of the server is up to the client.

The server runs on your computer and makes no network requests. It reads the files named in a request and writes the files named in `output`, with the rights of the user who started it.

## Reading files

Delimited text is read without settings: comma, tab, semicolon, pipe or spaces; decimal point or comma; UTF-8, UTF-16 or Latin-1. Units are taken from headers such as `Voltage (V)` or from a units row. Instrument header blocks, settings written beside the first rows, and columns of unequal length are handled. JCAMP-DX is read when its numbers are uncompressed.

When detection goes wrong, set the options by hand:

```json
{
  "data": {"file": "iv.csv", "delimiter": ",", "header": true, "skip_rows": 0, "decimal": "."},
  "series": [{"x": "Voltage", "y": "Light"}],
  "output": "out/iv.png"
}
```

### Spreadsheets

`.xlsx`, `.xlsm`, `.xlsb`, `.xls` and `.ods` are read directly. The table is looked for among titles, settings and summary rows, on the first visible sheet with at least two columns of numbers. Choose it yourself with `sheet` (name or number) and `range` (`"A4:D29"`, `"B:D"` or `"4:29"`, header included):

```json
{
  "data": {"file": "jv.xlsx", "sheet": "JV", "range": "A4:D29"},
  "series": [{"x": "Voltage", "y": "J", "label": "Film A"}],
  "output": "out/jv.png"
}
```

```bash
nungeum inspect examples/jv.xlsx --sheet JV
```

- `format` in the answer gives the sheet and cells used. `notes` lists the other sheets and tables, and rows below the table that were left out. Check both before using the numbers.
- When column names repeat under titles such as "Film A" and "Film B", the title is put in front: `Film A J`, `Film B J`.
- Formulas are read by their last saved value. A formula written by a program and never calculated has none; the notes say so.
- A date column stays as text, and a column with the seconds since the first row is added. Clock times and durations become seconds.
- Workbooks with a password are not read.

### Other sources

Data can also be given in the request: `{"columns": {"x": [1, 2, 3], "y": [2.1, 3.9, 6.2]}}`, or as arrays directly in a series. `null` is a missing value. Several files get names: `{"light": "a.csv", "dark": "b.csv"}`, used as `"data": "light"` in a series.

## Figures

### Series

| `type` | Draws | Main fields |
|---|---|---|
| `line` (default) | Connected line | `x`, `y`, `marker`, `dash` |
| `scatter` | Markers | `x`, `y`, `yerr`, `xerr` |
| `bar` | Bars, side by side when there are several series | text `x` for categories |
| `step` | Stair steps centered on x | `x`, `y` |
| `area` | Line filled down to zero | `x`, `y` |
| `band` | Filled band | `ymin`, `ymax` |
| `histogram` | Histogram | `x`, `bins`, `density` |
| `function` | Curve from a formula in x | `expr`, `range` |
| `heatmap` | Colored cells with a color bar | `x`, `y`, `z`, `colormap` |
| `contour` | Contour lines and the bands between them | `x`, `y`, `z`, `levels` |

All series except `heatmap` and `contour` accept `label`, `color`, `line_width`, `opacity`, `axis` (`"y2"` for a second y axis), `scale`, `offset` (for stacked spectra) and `transform` ([data steps](#data-steps)).

### Heat maps

![Two heat maps](docs/heatmap.png)

*[examples/heatmap.json](examples/heatmap.json), synthetic data*

```json
{
  "x": "Wavelength (nm)",
  "y": "Time (ns)",
  "z": {"label": "PL intensity (a.u.)", "min": 0, "max": 1},
  "series": [{"type": "heatmap", "data": "map.csv", "x": "Wavelength", "z": "*"}],
  "output": "out/map.png"
}
```

The values can come in three forms:

| Data | Request |
|---|---|
| One row per point | `"x": "T", "y": "V", "z": "I"` |
| A table whose column names are positions (`0 ns`, `2 ns`, …) | `"x": "Wavelength", "z": "*"`, or `"y"` instead of `"x"` if the names belong on x |
| A matrix in the request, one inner array per y | `"x": [1, 2, 3], "y": [10, 20], "z": [[1, 2, 3], [4, null, 6]]` |

- `z` beside `x` and `y` is the color scale: `label`, `min`, `max`, `scale` (`"log"`), ticks and `format`.
- A log scale has no color for values at or below zero. They stay blank with a warning, or take the lowest color with `"nonpositive": "lowest"`; `"blank"` keeps them blank without the warning.
- `colormap` is `viridis` (default), `plasma`, `inferno`, `grayscale` or `coolwarm`, reversed with `-r`, or a list of colors. `coolwarm` is centered on zero when the values have both signs.
- `show_values` writes the number into each cell. `colorbar: false` leaves out the bar.
- Text positions become categories. Cells of an uneven grid meet halfway between points. Empty cells stay blank, and values at the same point are averaged; the report says so.
- Points that do not form a grid give a warning. `interpolate: true` fills the space between them.
- Lines, points and annotations can be drawn on top.

### Contours

![A filled contour with labels, and one from scattered points](docs/contour.png)

*[examples/contour.json](examples/contour.json), synthetic data*

```json
{
  "data": "process.csv",
  "series": [
    {"type": "contour", "x": "Temperature", "y": "Time", "z": "PCE", "levels": [5, 10, 15, 20], "level_labels": true},
    {"type": "scatter", "x": "Temperature", "y": "Time", "color": "black", "marker_size": 1.6}
  ],
  "output": "out/window.png"
}
```

- `contour` takes the same data, `z` scale and `colormap` as a heat map. `levels` on a `heatmap` draws contour lines over its cells.
- `levels` is about how many lines (default 8), or a list of values. `level_labels` writes the values on the lines, where no other line is in the way.
- `color`, `line_width` and `dash` set the lines; `line_width: 0` leaves only the bands, and `"fill": "none"` only the lines. Without `color`, each line is black or white, whichever shows better.
- Points that do not form a grid are joined to triangles (Delaunay) with linear interpolation, and nothing is drawn outside them. On a grid, a gap stays blank unless `interpolate` is `true`.
- The report lists each level with its number of lines and how many of them are closed.

### Axes

An axis is a label, or an object with `label`, `min`, `max`, `scale` (`"log"`), `tick_step`, `ticks`, `tick_labels`, `minor`, `format` (`".2f"`, `".1e"`, `"%"`), `invert` and `grid`. Without a label, the column name and unit are used.

### Label markup

| Write | Get |
|---|---|
| `cm^{-2}` | cm⁻² |
| `E_{ads}` | E with subscript ads |
| `2\theta (\degree)` | 2θ (°) |
| `\AA`, `\mum` | Å, μm |
| `\textit{T}`, `\textbf{a}` | italic, bold |

In JSON, write each backslash twice: `"2\\theta"`.

### Annotations

`text`, `arrow`, `hline`, `vline`, `hspan`, `vspan`, `line` and `rect`. Positions are in axis units, or in fractions of the plot area with `"coords": "axes"` where offered.

```json
{
  "data": "iv.csv",
  "x": {"label": "Voltage (V)", "max": 1.2},
  "y": {"label": "Current density (mA cm^{-2})", "min": 0, "max": 25},
  "series": [
    {"x": "Voltage", "y": "Light", "label": "Light"},
    {"x": "Voltage", "y": "Dark", "label": "Dark", "dash": "dash"}
  ],
  "legend": "left",
  "annotations": [
    {"type": "vspan", "x1": 0.98, "x2": 1.06},
    {"type": "text", "x": 0.96, "y": 10, "anchor": "right", "text": "maximum power"}
  ],
  "output": "out/annotated.png"
}
```

### Several panels

```json
{
  "preset": "double",
  "height": 65,
  "layout": {"cols": 2, "tags": true},
  "panels": [
    {"x": "Time (ns)", "y": "PL (a.u.)", "series": [{"data": "decay.csv", "x": "Time", "y": "PL"}]},
    {"x": "2\\theta (\\degree)", "y": "Intensity", "series": [{"data": "spectrum.csv"}]}
  ],
  "output": "out/two.png"
}
```

`layout` takes `rows`, `cols`, `hgap`, `vgap`, `share_x`, `share_y` and `tags`. `row`, `col`, `rowspan` and `colspan` place a panel by hand.

### Size and style

| `preset` | Size | Text |
|---|---|---|
| `single` (default) | 85 mm wide | 7 pt |
| `double` | 178 mm wide | 7 pt |
| `square` | 85 × 85 mm | 7 pt |
| `slide` | 254 × 143 mm | 16 pt |

`width`, `height`, `unit` and `dpi` override the preset. `style` takes `font`, `font_size`, `line_width`, `marker_size`, `axis_width`, `tick_length`, `tick_direction`, `frame` (`"open"`), `mirror_ticks`, `minor_ticks`, `grid`, `background` and `palette` (`okabe-ito`, `tol-bright`, `tol-muted`, `classic`, `grayscale`, `viridis`, `plasma`, `inferno`, `coolwarm`, or a list of colors).

`legend` is a position (`"best"`, `"top-left"`, `"outside-right"`, …) or `false`. By default it takes the emptiest corner, and the y axis is extended when no corner is free.

## Fitting

```json
{
  "data": "spectrum.csv",
  "model": "2 gaussian + linear",
  "range": [13, 16],
  "params": {"gaussian1_center": {"init": 14.1, "min": 14, "max": 14.2}},
  "output": "out/fit.png"
}
```

![Two Gaussians on a sloping background, with residuals](docs/fit.png)

`output` draws the data, the fit, its components and the residuals. Starting values are estimated, so `params` is optional. A parameter can be a starting value, or an object with `init`, `min`, `max` and `fixed`.

| Model | Parameters |
|---|---|
| `constant`, `linear`, `poly2`, `poly3`, … | `c`; `intercept`, `slope`; polynomial coefficients |
| `gaussian` | `height`, `center`, `fwhm` |
| `lorentzian` | `height`, `center`, `fwhm` |
| `pseudo_voigt` | `height`, `center`, `fwhm`, `eta` |
| `exp_decay` | `y0`, `amplitude`, `tau` |
| `biexp_decay` | `y0`, `a1`, `tau1`, `a2`, `tau2` |
| `stretched_exp` | `y0`, `amplitude`, `tau`, `beta` |
| `power_law` | `amplitude`, `exponent` |
| `logistic` | `bottom`, `top`, `x0`, `k` |
| `hill` | `vmax`, `k`, `n` |
| `sine` | `y0`, `amplitude`, `frequency`, `phase` |
| `expr` | your own names, from the formula in `expr` |

Join models with `+`, and repeat one with a number: `"2 lorentzian + constant"`. Parameters are then named after the component, such as `lorentzian2_center`; the short name `center` is enough when only one component has it. `nungeum models "2 lorentzian + constant"` lists them.

A sum has one constant background. In `"2 exp_decay + constant"` both `y0` are held at 0 and `constant1_c` is fitted; a note says so. The report of several `exp_decay` includes their mean lifetimes, as for `biexp_decay`.

Your own formula:

```json
{
  "data": "decay.csv",
  "y": "PL",
  "model": "expr",
  "expr": "A*exp(-(x/tau)^b) + c",
  "params": {"A": 1, "tau": 20, "b": {"init": 1, "fixed": true}, "c": 0}
}
```

`yerr` names a column of 1σ uncertainties and makes the fit weighted. Errors are scaled by the reduced chi-square unless `absolute_sigma` is `true`. `predict` evaluates the fitted curve at given x values.

Raw counts, such as photons or detector counts, need no `yerr`. `"weights": "poisson"` weights each point by its expected count, and the reduced chi-square then tells whether the model fits:

```json
{
  "data": "spectrum.csv",
  "model": "2 gaussian + linear",
  "range": [13, 16],
  "weights": "poisson",
  "figure": {"y": {"label": "Counts", "scale": "log"}},
  "output": "out/counts.png"
}
```

`figure` changes the look of the picture: `x` and `y` (a label or an [axis](#axes) object), `title`, `legend`, `preset`, `width`, `height`, `unit`, `dpi` and `style`. With `weights`, the lower panel shows residuals in units of their uncertainty.

### Reading the answer

Shortened answer of `nungeum fit '{"data": "examples/decay.csv", "y": "PL", "yerr": "err", "model": "exp_decay"}'`:

```text
"converged": true,
"params": {
  "tau": {"value": 21.37355626, "stderr": 0.2676, "ci95": [20.837783, 21.909329]}, …
},
"derived": {"half_life": {"value": 14.81502, "stderr": 0.1855}},
"stats": {"reduced_chi2": 0.78915152, "r2": 0.9982986061, …},
"warnings": []
```

- `converged` must be `true`.
- `stderr` is one standard error; `ci95` is the 95% confidence interval.
- `warnings` lists reasons to distrust the numbers. Pass them on with the result.
- A high R² alone does not show that the model is right. Look at the residuals.
- Without `yerr` or `weights`, chi-square is in units of y² and says nothing by itself.

### Global fits

Several datasets can be fitted at once with parameters in common. Here three films share both lifetimes and keep their own amplitudes ([examples/global.json](examples/global.json), synthetic data):

```json
{
  "data": "decays.csv",
  "x": "Time",
  "model": "biexp_decay",
  "shared": ["tau1", "tau2"],
  "datasets": [{"y": "Film A"}, {"y": "Film B"}, {"y": "Film C"}],
  "output": "out/global.png"
}
```

![Three decays with shared lifetimes](docs/global.png)

- `shared` names the common parameters. All others are fitted for each dataset.
- An entry of `datasets` can have its own `data`, `x`, `y`, `yerr`, `steps`, `range`, `label` and `params`; what it leaves out comes from the request. A known constant of one dataset, such as a temperature in `expr`, goes in its `params` as `{"init": 300, "fixed": true}`.
- `sharing_test` compares the result with separate fits (F test, or chi-square with `absolute_sigma`) and lists the separate values. A small `p` means the datasets do not agree on the shared parameters, and gives a warning.
- Without `yerr`, a dataset with much larger y values dominates; the report says so.

## Peaks, areas and single values

```json
{
  "data": "spectrum.csv",
  "steps": [{"op": "baseline"}, {"op": "smooth", "window": 9}],
  "options": {"min_prominence": 200}
}
```

`peaks` returns position, height, prominence and width at half prominence. Without `min_prominence`, the threshold is taken from the noise and ripple around each peak. That default favors few false peaks and can miss weak ones; the report says how many maxima were left out. Other options are `min_height`, `min_distance`, `max_peaks` and `valleys`.

`integrate` takes `ranges`, a list of `[from, to]` intervals, and uses the trapezoid rule.

`values` reads numbers off a curve. This gives the current density at 0 V and the voltage where the current crosses zero:

```json
{"data": "iv.csv", "x": "Voltage", "y": "Light", "at": 0, "level": 0}
```

`at` and `level` take a number or a list, and `y` can be a list of columns. Every crossing is listed, in the order measured, so both directions of a sweep appear. The highest and lowest points are given too. Values between points come from a straight line, so smooth noisy data first or fit a model.

## Data steps

Used as `transform` in a series and as `steps` in `fit`, `peaks`, `integrate` and `transform`. They run in order.

| `op` | Does | Options |
|---|---|---|
| `crop` | Keep an x interval | `min`, `max` |
| `filter` | Keep rows where a condition holds | `expr` |
| `compute` | New column from a formula | `expr`, `as`, `unit` |
| `scale` | Multiply and shift | `factor`, `offset` |
| `smooth` | Savitzky–Golay, moving average or median | `method`, `window`, `order` |
| `baseline` | Subtract a background | `method` (`als`, `polynomial`, `linear`, `constant`), `lambda`, `p`, `order`, `regions` |
| `normalize` | By maximum, range, area, sum or the value at one x | `method`, `at`, `range` |
| `derivative` | First or second derivative | `order` |
| `integrate` | Running integral | |
| `interpolate` | Even x grid | `method`, `n` or `step` |
| `sort` | Order rows, by x unless told otherwise | `by`, `descending` |
| `drop_missing` | Drop rows with gaps | `columns` |
| `group` | One row per value of a column, with means and spreads | `by` (a column or a list) |

```json
{
  "data": "iv.csv",
  "steps": [
    {"op": "compute", "expr": "Voltage * Light", "as": "Power", "unit": "mW/cm2"},
    {"op": "filter", "expr": "Power > 0"}
  ],
  "output": "out/power.csv"
}
```

Put column names with spaces or symbols in backticks inside a formula. Conditions can use `&&`, `||`, `!` or `and`, `or`, `not`, and chains such as `-20 < V < 20`.

A column made by a step can be used as `x`, `y` or `z` like any other.

`group` averages repeated measurements. Each numeric column keeps its name and holds the mean; `PCE_sd` is the standard deviation (n − 1), `PCE_se` the standard error, and `n` the number of rows:

```json
{
  "data": "batch.csv",
  "series": [
    {
      "type": "bar", "x": "Treatment", "y": "PCE", "yerr": "PCE_sd",
      "transform": [{"op": "group", "by": "Treatment"}]
    }
  ],
  "output": "out/batch.png"
}
```

## Reports and errors

`plot` returns the size, the data sources with their SHA-256, and for each panel the axes, legend position and series. `points_outside_axes` counts data hidden by the axis limits. `diagnostics` holds what to fix (`warning`) or to know (`info`):

| About | Codes |
|---|---|
| Text | `text_overlap`, `text_off_page`, `font_too_small`, `repeated_tick_labels`, `markup` |
| Legend and notes | `legend_on_data`, `legend_on_annotation`, `legend_too_big`, `no_legend`, `fit_text_on_data`, `annotation_on_data`, `annotation_outside` |
| Data | `gap_in_data`, `missing_values`, `log_nonpositive`, `series_not_visible`, `level_not_reached`, `no_room_for_labels`, `nothing_to_draw`, `empty_series`, `empty_panel` |
| Look | `same_look`, `low_contrast`, `no_axis_label`, `unused_y2` |
| Fit | `fit_warning` |

`fit` puts doubts about the numbers in `warnings`, and problems of its picture in `diagnostics`.

Errors are JSON too, with the place and, where possible, a suggestion:

```text
{"error": {"code": "column_not_found",
           "message": "no column named 'Lihgt'",
           "hint": "did you mean 'Light'? available columns: Voltage, Light, Dark",
           "at": "series[0].y"}}
```

Exit status: 0 done, 1 failed, 2 bad request.

## Accuracy

**Against SciPy.** Six fits (two Gaussians on a line, weighted exponential with relative and with absolute errors, pseudo-Voigt, logistic, sine) were compared with `scipy.optimize.curve_fit` on synthetic data. Parameters agreed to within 1e-6 of a standard error, standard errors to within 0.03%. Another 200 fits (Lorentzian, biexponential, stretched exponential, power law, Hill; 40 random curves each) reached the same minimum, with standard errors within 0.05%.

**Global fits against SciPy.** Six synthetic cases (2 to 6 datasets) agreed with `scipy.optimize.least_squares`: parameters within 1e-5 standard errors, standard errors within 0.04%. In 400 simulated cases where sharing was correct, `p` fell below 0.05 in 5% of them.

**Count weights against maximum likelihood.** 120 simulated decays and peaks with Poisson noise gave the parameters of greatest likelihood found by a separate search with SciPy, to within 1e-4 standard errors. The reduced chi-square averaged 1.00.

**Contours against matplotlib and SciPy.** On four synthetic grids (saddles, missing values, log axes) the lines were as many as those of contourpy and lay on them to the rounding of the file, and the filled areas agreed to 1e-4 of the panel. Interpolated values matched `scipy.interpolate.griddata` with `rescale=True` to the resolution of the colors.

**On real files.**

- 36 workbooks (measurements, course data, equipment lists): 2.7 million numeric cells were identical to those read by openpyxl. Which rows belong to the table is a judgement, so check `range`.
- Four solar-cell J-V scans: short-circuit current, open-circuit voltage and maximum power agreed with the values written by the instrument to within 0.2%.
- Four X-ray diffraction scans: 43 of 50 peaks found by a separate analysis program were matched to within 0.05° with the default threshold. Weak peaks account for most of the rest. Global fits of the strongest peak in all four scans reached the same minimum as SciPy.
- 11,574 temperatures from ocean depth profiles, averaged onto a grid for a heat map: the number of cells and the coldest and warmest cell agreed with pandas.
- Emission spectra, a temperature log, a Franck-Hertz sweep and an NMR spectrum were read and drawn, without reference values to compare.

This is an early release. Check important results with a second program.

## Limits

- No 3D plots.
- One heat map or contour per panel. Interpolation is linear, not smoothed.
- Spreadsheets are read, not written; results are saved as CSV.
- `.xlsb` files are read by the same library but were not tested here.
- No interactive window.
- Text layout is computed from built-in Helvetica widths. With a very different font, check the picture as well as the report.

## Development

```bash
cargo test
```

CI runs the tests on Linux, macOS and Windows. Pushing a tag `v*` builds the release archives and makes a draft release.

| Path | Contents |
|---|---|
| `src/table.rs`, `src/sheet.rs` | Reading text files, spreadsheets |
| `src/ops.rs` | Data steps, peaks, areas |
| `src/fit.rs` | Models and least squares |
| `src/plot/` | Layout, drawing, checks, PNG and PDF |
| `src/api.rs` | The commands |
| `src/mcp.rs`, `src/main.rs` | MCP server, command line |
| `src/guide.md` | The guide shown to agents |

Bug reports are welcome in [Issues](https://github.com/jongsu-king/nungeum/issues). A small file that reproduces a reading problem helps most; remove anything private first.

## License

MIT, see [LICENSE](LICENSE). Release archives include the licenses of the bundled crates in `THIRD_PARTY_LICENSES.txt`.
