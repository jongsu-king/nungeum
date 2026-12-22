# Changelog

## 0.4.1 - 2026-12-22

- Fixed: a column made by a step (`"as"`) could not be named as `x`, `y` or `z` of a series, nor as `x` of a fit.
- Fixed: values on contour lines could be crossed by a neighbouring line, which made a minus sign look like part of the line. A value is now written only where no other line passes, and the report says which lines have none.
- The figure of a fit with a `range` shows that range instead of all data.
- Conditions accept `and`, `or`, `not` and chains such as `-20 < V < 20`.

## 0.4.0 - 2026-12-22

- Contours: series type `contour`, filled or as lines, with values on the lines; `levels` draws contour lines over a `heatmap`.
- `interpolate` fills the space between scattered points of a heat map. Contours do this by themselves.
- Global fits: `fit` takes several `datasets` and the names of `shared` parameters, and tests whether sharing is justified.

## 0.3.0 - 2026-12-22

- Heat maps: series type `heatmap` with a color bar, from a table of points, a table whose column names are positions, or a matrix. Linear and log color scales, five color maps, values written into cells.
- A table whose column names are numbers (`T, 100, 200, 300`) is read with those names, also when the corner is empty.

## 0.2.0 - 2026-12-22

- Reads spreadsheets: `.xlsx`, `.xlsm`, `.xlsb`, `.xls` and `.ods`. The table is found among titles, settings and summary rows; `sheet` and `range` choose it by hand.
- `inspect` takes `--sheet` and `--range`.

## 0.1.1 - 2026-12-22

- Tick labels at a corner where both axes start at zero are no longer reported as overlapping.
- Detailed README in English and Korean.

## 0.1.0 - 2026-12-22

First release: `inspect`, `plot`, `fit`, `peaks`, `integrate`, `transform`, `models`, `schema`, `guide` and an MCP server.

Fixed after trying real measurement files, before this release:

- Instrument settings written to the right of the first rows no longer cost those rows and the column names.
- Columns of unequal length are read in full.
- JCAMP-DX with plain numbers is read; compressed JCAMP-DX is refused instead of being misread as a table.
- The default peak threshold follows the ripple around each peak, so spectrometer ripple is not listed as peaks.
- Sine fits search the frequency instead of starting from a rough guess.
- A line drawn across a stretch without data, and x values that change direction, are reported.
