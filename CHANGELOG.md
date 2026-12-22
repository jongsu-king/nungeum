# Changelog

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
