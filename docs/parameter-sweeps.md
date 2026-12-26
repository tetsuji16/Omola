# Parameter sweeps

Omola runs a model once per combination of parameter values in three places. All of them
use the same value syntax and the same limit of 100 runs, and every run is an ordinary
OMC simulation with the values passed as `-override`.

## Values

Each parameter takes either a list or a range:

- `0.5, 0.7, 0.9`: these values, in this order. A repeated value is refused.
- `0.5:0.9:3`: 3 evenly spaced values from 0.5 to 0.9, including both exact binary64 endpoints. Interior values round once from the exact weighted rational, avoiding overflow in extreme ranges. If the requested grid cannot represent that many distinct ordered binary64 values, it is rejected before creating any output or launching the compiler. Result labels use round-trip numeric representations instead of rounding distinct values to the same text.

The runs are every combination of the values, the last parameter changing fastest. Two
parameters with 2 and 3 values give 6 runs.

## `omola sweep`

```sh
omola sweep --model examples/BouncingBall.mo --class BouncingBall --stop-time 1 \
  --parameter restitution=0.5,0.8 --parameter initialHeight=1:2:2 --output sweep-out
```

Each run is written to `sweep-out/run-001`, `run-002` and so on, with its result file and
run-metadata sidecar, exactly as `omola simulate` writes them. `sweep-out/sweep.json`
lists every run with its values, its status (`ok` or `failed`), its result file and the
error of a failed run. A failed run does not stop the others, and the command exits with an
error when any run failed. An existing `sweep.json` is never overwritten. Invalid
common simulation settings are rejected before creating output or invoking the
compiler; they are not recorded as failures of individual runs. The single and
multi extended-model bridge calls follow the same preflight rule.

`--start-time`, `--stop-time`, `--tolerance`, `--method`, `--number-of-intervals`,
`--output-interval` and `--result-format` are passed to every run. `--max-runs` lowers the
limit.

### Rank a finite grid by one terminal objective

```sh
omola sweep --model examples/BouncingBall.mo --class BouncingBall --stop-time 1 \
  --parameter restitution=0.5:0.9:5 --output ranked-out \
  --objective-final height --direction max
```

Supply both `--objective-final NAME` (one exact scalar result-variable name, not
the time column) and `--direction min|max`. The objective is the last stored,
post-event value for that variable, not a value interpolated or extrapolated
to the requested stop time. The stored terminal timestamp must equal the requested
binary64 stop time (default 1) exactly. A result that ends early or late, including
a one-ULP mismatch, cannot be ranked. Both MAT and CSV use the existing validated
result readers; missing, ambiguous, malformed or non-finite result data is refused.

The ordinary run list is retained, with `final_names`, `final_values` and
`final_time` for successfully observed candidates. The additional
`objective_ranking` object records `variable`, `direction`, `terminal_time`, and
`status`. Only if every requested candidate succeeds and has a validated finite
objective at that terminal time is its status `complete` and a
`best_candidate` published with one-based `ordinal`, `run`, exact binary64
parameter `values`, and `objective`. Exact objective ties keep the first
candidate in stable sweep order. Otherwise the status is `incomplete`, no
`best_candidate` is present, all run records/errors are retained, and the CLI
exits unsuccessfully. Without the two options, ordinary sweep output is unchanged.

This is a comparison of the requested finite grid only, not continuous/global
optimization, parameter identification, DOE, Monte Carlo, or native Dymola
compatibility.

## `Dymola.simulateMultiExtendedModel`

```sh
omola bridge call --function Dymola.simulateMultiExtendedModel --model FILE.mo \
  --class Modelica.Class --initial-names a,b --initial-values "1,2;3,4" --output DIR
```

Each row of `initialValues` is one run, applied to `initialNames` as start values, as
`simulateModel` with `initialNames` does. The original numeric spellings are preserved
through each run's generated-variable type validation, rather than being rounded and
re-serialized first. Malformed or repeated initial names are rejected before any output
or compiler invocation. In `sweep.json`, `requested_values` contains the exact strings of
each nonempty initial-value row, including failed rows; the existing numeric `values`
is a binary64 display projection. Successful run metadata also retains requested
initial values. The optional `--final-names y,x` records ordered last stored samples
and their time for successful rows. Failed rows carry diagnostics without fabricated
final values, and later rows still execute. This is a partial mapping, not a native
Dymola status or return matrix.

## GUI

**Simulation > Sweep Parameters** takes one row per parameter, each with its values in the
syntax above, and **Add Parameter** adds a row. The runs are simulated one after another and
kept, so their curves are plotted together; each result is labelled with its values, for
example `[restitution=0.5, initialHeight=1]`. **Stop** ends the sweep, and a failed run
stops the remaining ones.

## Evidence

The compatibility fixture `first-order-sweep` simulates `FirstOrder` with two start values
of `x` and fails when the runs end with the same value, so a start value that OMC ignored
is caught. CI also runs `omola sweep` and `Dymola.simulateMultiExtendedModel` on the
bouncing ball. The pinned Linux OpenModelica integration also runs one analytic
terminal-objective test: the five-candidate grid from -1 to 3 is evaluated at
t=1 using a real model with x(0)=0, der(x)=1 and objective=(p-2)^2*x. It checks
the independently known terminal values and selected finite-grid minimum
(CSV) and maximum (MAT); this is not a native Dymola or global-optimization
measurement.
