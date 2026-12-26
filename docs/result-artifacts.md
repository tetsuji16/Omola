# Result artifacts

`omola simulate` writes the result file produced by the selected OpenModelica Compiler and an adjacent JSON sidecar (`<result-stem>.json`). The versioned sidecar records Unix-millisecond start/completion times, Omola/OMC versions, source path and class, numeric parameter overrides, result path, and the solver-options text reported by OMC. Units are not reported by this adapter. For MOS script simulations, the `model` field is the class source reported by OpenModelica in the same compiler invocation, if it matches an explicitly requested user source; otherwise it is JSON `null` (for example, a class supplied by a library or an unavailable source report). The added `requested_sources` array lists the canonical user source paths in session order, not a guarantee that every file was successfully loaded. Other simulation commands retain the existing model-path string and do not add this field. Source provenance does not establish the complete transitive dependency closure. CLI and project-manifest overrides currently accept finite numeric scalar values only.

Numeric overrides are passed using OpenModelica's documented [`simulate` scripting API](https://git.openmodelica.org/Documentation/OpenModelica.Scripting.simulate.html) and the runtime [`-override` flag](https://openmodelica.org/doc/OpenModelicaUsersGuide/1.27/simulationflags.html). The sidecar records requested values, not effective post-initialization readback.

`omola simulate --result-format csv` asks OMC for the text result (`<prefix>_res.csv`, `outputFormat="csv"`) instead of the binary `.mat`, and the GUI's Simulation Setup exposes the same choice as "Result file format". The text result is decoded by Omola itself (`omola_core::mat::read_csv_trajectory`) with the same rules as `results inspect`: a `time` first column, at least one variable, finite numbers on every row, and RFC 4180 quoting so a name such as `"plant, output"` stays one column, including names containing escaped quotes and embedded line breaks. Inspection and trajectory readers share one parser. Rows at solver events repeat the previous timestamp and are kept, because dropping them would hide a discontinuity. `--variable-filter` is passed to OMC as its regular-expression `variableFilter`.

`omola results inspect FILE.csv` accepts UTF-8 CSV with a `time` first column and at least one variable. All trajectory readers reject duplicate/empty headers, blank records and cells, malformed quoting, non-finite/non-numeric data, uneven rows, and decreasing time. Records use LF or CRLF separators; a bare carriage return outside quotes is rejected, while a quoted carriage return stays in the field. Numeric fields may have surrounding whitespace; nonempty names retain their exact characters (including whitespace), and whitespace after a closing quote before a field separator is accepted. For plot, query and export, use `--variable NAME` (repeat for multiple literal names) for exact selection, including outer whitespace, commas and quotes. `--variables x,y` remains a comma-delimited list: unambiguous literal or trimmed names resolve to one column; conflicting spellings or a full comma-list matching a literal column are rejected. The two forms cannot be mixed. SVG preserves exact XML attribute identity; invalid XML characters are rejected rather than producing malformed SVG. SVG export reserves room for the full legend, a minimum chart area and numeric-axis labels within the requested image dimensions. Longer labels use a conservative sans-serif width estimate to reduce the number of columns; if the chart or a legend entry cannot fit, the export reports an explicit size error instead of writing a clipped image or replacing an earlier plot. Increase the width/height or select fewer variables. Actual font metrics differ across SVG viewers. Equal adjacent times are allowed for solver event points. `omola results inspect FILE.mat` validates native-supported MAT metadata before delegating header and variable discovery to OMC. Inspection, plotting and CSV export also accept the `.dsres` suffix when the content is a supported binary MAT Atrajectory 1.1 result. Unsupported or damaged content is rejected; the suffix alone is not evidence of compatibility.

`omola results export-csv FILE.mat --variables x,y --output FILE.csv` writes `time` plus the selected scalar variables in the requested order. CSV subset export also accepts FILE.csv using the same validated trajectory reader. Native MAT names are selected as decoded by the supported MAT layout; existing padding and string encoding limitations remain. Arbitrary literal names are never passed to the OpenModelica expression fallback, which only accepts simple qualified identifiers. For MAT trajectories its native reader supports, export preserves the stored sample precision and row order, including repeated event times. If the Aclass header does not identify a layout supported by the native reader, export still tries the OpenModelica scripting adapter. Once a supported Atrajectory 1.1 layout is identified, invalid dataInfo shape, nonintegral or out-of-range dataset/index, unknown dataset, zero index or out-of-matrix index is rejected before selection; viewing, selected export, query and inspection do not retry a recognized malformed result through OpenModelica. Signed negative indices remain valid aliases. That fallback uses 13 significant digits to avoid OpenModelica 1.27.1's formatter truncation and may round values. CSV does not carry the descriptions or units.

MAT inspection uses OpenModelica. Omola's own reader, `omola_core::mat` (used by the GUI plot window, `omola results plot` and MAT-to-CSV export), decodes the published MATLAB v4 `Atrajectory` version 1.1 layout: `Aclass`, `name`, `description`, `dataInfo`, `data_1`, `data_2`. Dymola's default result file `dsres.mat` is documented to use the same layout, so the reader covers it in this scope:

- `binTrans` and `binNormal` storage, little- and big-endian;
- double- or single-precision `data_1`/`data_2` (Dymola stores single precision by default);
- `time` as the abscissa (`dataInfo` data set 0), including the Dymola convention of `time` in column 1 of both `data_1` and `data_2`;
- parameters in `data_1`, expanded over the time grid;
- negative `dataInfo` indices, which mark sign-inverted aliases, in either data set.

This is tested with files generated from the format description only (`crates/omola-core/src/mat.rs` tests); no file written by Dymola has been measured, and none is committed. The version 1.0 layout and the interpolation/extrapolation columns of `dataInfo` are not used. Native Dymola file compatibility has not been measured.

### Time extraction and interpolation (D11)

`omola results query FILE --variables k,v --output subset.csv --range 1,2`
selects variables in the requested order and retains **all** stored rows within the
inclusive interval. No new samples are invented. Empty selections are rejected.

`omola results query FILE --variables v --output values.csv --at 0,0.5,1 --event-side after`
linearly interpolates between distinct time groups. At an exact repeated timestamp,
`before` returns its first stored row and `after` its last stored row. Off-event
interpolation uses the last row at the left time and first at the right time,
never interpolating across a jump. Linear interpolation uses the directly computed distance to the closer endpoint, with exponent-scaled arithmetic when a representable value increment has an underflowing normalized time ratio. This avoids avoidable cancellation and intermediate underflow for finite data. For nonzero opposite-sign endpoints, the weighted value is computed as an exact rational from the stored binary64 samples and query time, then rounded to nearest binary64 (ties to even), so a zero crossing does not acquire a residual from a rounded time fraction. Other finite intervals use the fast floating-point path; no arbitrary-precision result representation is promised. Finite, strictly increasing query times are
required, and extrapolation is rejected. With `--interpolation hold`, an off-event query returns the last stored value before the query, suitable for discrete signals; exact-event side still applies. The command does not infer continuity from the file or reinterpret solver-specific metadata. Select discrete and continuous signals separately when different methods are needed. These are Omola semantics, not measured
Dymola readTrajectory compatibility or solver-specific interpolation rules. The
native Rust API is `TrajectoryResult::window` / `sample_at`; it retains selected
variable descriptions and parameter flags, and includes an explicit time column compatible with the existing MAT writer. CSV output includes the time column only once and does not preserve metadata.

Both commands accept MAT, MAT-backed DSRES, and CSV; they refuse to overwrite
existing files. The targeted CLI fixture checks explicit event sides, interpolation
on both sides, inclusive event-row extraction, constants, and invalid queries.
Dymola's native runtime and GUI/API parity have not been measured by this fixture.

In the GUI, select curves in a single plot diagram, then choose **Simulation →
Plot → Query CSV**. The dialog lists the captured result and curves, offers stored
samples in an inclusive range or evaluation at explicit times, and exposes
hold/linear interpolation and event-side selection. The CSV bytes are computed
before choosing the save location, so subsequent result/diagram changes cannot
retarget a pending export. Mixed-run curves must be separated into diagrams.
**Export CSV** preserves the existing trajectory format (`time` followed by
variables) for a single-run diagram. For a diagram comparing multiple runs, it
instead exports a long-form comparison table with columns
`run_id,run_label,variable,sample_index,time,value`. Each selected curve is
exported in curve order, with its own stored samples in original order and a
zero-based sample index (including repeated event times). No interpolation or
alignment across runs is performed. The run ID distinguishes identical labels. A missing run, missing curve, or
empty/incomplete sample set is an export error detected before writing.
This comparison table is intended for spreadsheets/data analysis, not the
single-trajectory `omola results inspect` parser. These are Omola export behaviors; native
Dymola UI compatibility is not established.
