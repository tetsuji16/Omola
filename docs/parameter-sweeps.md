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
error when any run failed. An existing `sweep.json` is never overwritten.

`--start-time`, `--stop-time`, `--tolerance`, `--method`, `--number-of-intervals`,
`--output-interval` and `--result-format` are passed to every run. `--max-runs` lowers the
limit.

## `Dymola.simulateMultiExtendedModel`

```sh
omola bridge call --function Dymola.simulateMultiExtendedModel --model FILE.mo \
  --class Modelica.Class --initial-names a,b --initial-values "1,2;3,4" --output DIR
```

Each row of `initialValues` is one run, applied to `initialNames` as start values, as
`simulateModel` with `initialNames` does. The runs and `sweep.json` are the same as for
`omola sweep`. Dymola's `finalNames` argument and the matrix of final values that Dymola
returns are not mapped: read the values from each run's result file, for example with
`omola results plot` or the `.mat` reader. This is a partial mapping, not a Dymola
implementation.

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
bouncing ball.
