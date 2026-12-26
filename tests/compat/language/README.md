# Representative Modelica language conformance (D08, #188)

`LanguageStudy.mo` is an original MIT fixture. The inherited partial model has
an initial equation `inheritedState = 2` and derivative `rate`. The default
replaceable model sets the inherited parameter to 1, while a constrained
redeclare selects the alternate model with rate 3. The two independent
closed-form references are therefore `x(t) = 2 + t` and `x(t) = 2 + 3t`, for
`0 <= t <= 1`. No simulator supplies the reference.

Run the targeted real-backend test with OpenModelica 1.27.1:

```sh
cargo test -p omola --test numerical_compat -- --ignored --nocapture inheritance_redeclare_and_initial_equations_match_independent_analytic_trace
```

It invokes the actual CLI for both `check` and `simulate` (DASSL, four output
intervals, tolerance 1e-10), reads stored CSV samples without interpolation,
requires all five requested output points, and compares every sample to the
corresponding analytic trajectory with absolute tolerance 1e-8. It deliberately
rejects an incompatible redeclare (missing inherited interface) and a Real
initial equation assigned a Boolean; both use the same valid source package.
The negative cases require the compiler's semantic error diagnostic, not merely
a nonzero exit status. Previously generated positive CSV and metadata files
must remain byte-identical after the checks. An ordinary local oracle test
challenges missing, incorrect, nonfinite and reordered samples.

The existing Linux CI `numerical_compat -- --ignored` runs this test with real
OMC. The local oracle is not an OpenModelica measurement; the real-backend
results must be taken from that exact CI run. Native Dymola 2026x R1 is not
measured. This is a bounded D08 increment; broader inheritance/redeclare
combinations, initialization structural rules and stream, clock, state machine,
external C, array/event conformance categories remain incomplete. It does not
change the existing corpus's pass/fail thresholds.
