# nungeum

[한국어](README_KO.md)

Scientific graphs and curve fitting for AI agents. Send a JSON request, get a JSON report and a figure (PNG, SVG, PDF). One executable, used from the command line or as an MCP server.

![Example with four panels](docs/panels.png)

- **Figures are also described in words.** The report gives axis ranges, ticks, point counts and fit results, and `diagnostics` flags overlapping or cut-off text, a legend on top of data, and points outside the axes.
- **Bad requests fail loudly.** An unknown option is an error that says where it is and suggests the likely name.
- **Fits come with reasons for doubt.** Standard errors, convergence, parameter correlation and residual randomness are checked and listed in `warnings`.
- **Source data is safe.** A file that was read is never overwritten by `fit` or `transform`, and reports carry its SHA-256.

Version 0.1.0 is an early release. It has been tested on synthetic data and on a small set of real files: X-ray diffraction, solar-cell J-V, emission spectra, a Franck-Hertz sweep, a temperature log and an NMR spectrum.

## Install

Download the archive for your system from [Releases](https://github.com/jongsu-king/nungeum/releases) and unpack it. The programs are not code-signed: on macOS, clear the download flag with `xattr -d com.apple.quarantine nungeum`; on Windows, SmartScreen may ask for confirmation.

## Build

Needs a recent stable Rust toolchain.

```bash
cargo build --release
```

The executable is `target/release/nungeum`. Text is drawn with the fonts installed on the system.

## Command line

```bash
nungeum inspect examples/spectrum.csv
nungeum plot examples/panels.json
nungeum fit examples/fit.json
```

A request is a JSON file, inline JSON starting with `{`, or `-` for standard input. Relative paths in a request file start from its folder. Exit status: 0 done, 1 failed, 2 bad request.

| Command | Purpose |
|---|---|
| `inspect` | Columns, units, ranges, first and last rows |
| `plot` | Line, scatter, bar, step, area, band, histogram, function; second y axis, log axes, panels, annotations |
| `fit` | Peaks, decays, polynomials, logistic, sine, sums of these, or your own formula |
| `peaks`, `integrate` | Peak finding, areas |
| `transform` | Crop, baseline, smooth, normalize, derivative, computed columns; saves CSV |
| `models`, `schema`, `guide` | Fit models, request schemas, guide with examples |
| `mcp` | MCP server on standard input and output |

## MCP

Add it to the configuration of any MCP client. `plot` and `fit` also return a preview image.

```json
{"mcpServers": {"nungeum": {"command": "/path/to/nungeum", "args": ["mcp"]}}}
```

## Fit example

![Two Gaussians on a sloping background, with residuals](docs/fit.png)

Six fits (two Gaussians on a line, weighted exponential with and without absolute errors, pseudo-Voigt, logistic, sine) were compared with SciPy `curve_fit` on synthetic data. Parameters agreed to within 1e-6 of a standard error, standard errors to within 0.03%.

## Not there yet

Contour plots, heat maps and 3D, reading Excel files, an interactive window, global fits across datasets.

## Test

```bash
cargo test
```

All data in `examples/` is synthetic. MIT license.
