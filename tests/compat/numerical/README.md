# D12 numerical checks

Run `cargo run -p omola -- compat run --manifest tests/compat/numerical/manifest.toml --format json` with OpenModelica 1.27.x.
The two passing fixtures must report 18 and 12 comparisons respectively. A skip (e.g. no OMC) is **not** a measurement.
The Linux real-OMC job enforces those counts and a negative control via `cargo test -p omola --test numerical_compat -- --ignored --nocapture`.
These cases have no external library dependency; they compare OpenModelica with mathematics, not with Dymola.

- **StiffTracking**: subtract the slow-state equation from the fast-state equation. Their difference decays with eigenvalue −1000; the slow state has eigenvalue −1. With the stated initial conditions the solutions are `slow=exp(-t)` and `fast=exp(-t)-exp(-1000*t)`. Sample both at start, inside the fast transient (2, 4, 6 ms), during slow decay, and at the end. Merely testing the final state would miss an absent fast transient.
- **NonlinearConstraint**: the map `z → z+z³` is strictly increasing, hence the unique real solution of the algebraic equation is `z=2*x`. The state equation then gives `x=exp(-2*t)`. Check **both** the differential state and algebraic variable, including initialization and final time.

Both CSVs contain analytic values, not output copied from a solver. For each stored reference the pass condition is `|actual-reference| ≤ 1e-5 + 1e-5*|reference|`. The solver uses its standard DASSL setup; requested points lie on its 500-interval output grid. On mismatch, the report lists contiguous **sampled** time ranges per variable (up to eight ranges, with total count). This does not assert anything about unsampled instants. The comparison uses finite binary64 observations. If the absolute residual overflows, it reports an unavailable comparison instead of serializing a nonnumeric maximum or treating it as a match.

The version-wide inventory, quantitative event times, failure reasons during initialization, MultiBody reference cases and native Dymola comparisons are separate and are not established by these two cases.
