# D12 numerical checks

Run `cargo run -p omola -- compat run --manifest tests/compat/numerical/manifest.toml --format json` with OpenModelica 1.27.x.
The two passing fixtures must report 18 and 12 comparisons respectively. A skip (e.g. no OMC) is **not** a measurement.
The Linux real-OMC job enforces those counts and a negative control via `cargo test -p omola --test numerical_compat -- --ignored --nocapture`.
These cases have no external library dependency; they compare OpenModelica with mathematics, not with Dymola.

- **StiffTracking**: subtract the slow-state equation from the fast-state equation. Their difference decays with eigenvalue −1000; the slow state has eigenvalue −1. With the stated initial conditions the solutions are `slow=exp(-t)` and `fast=exp(-t)-exp(-1000*t)`. Sample both at start, inside the fast transient (2, 4, 6 ms), during slow decay, and at the end. Merely testing the final state would miss an absent fast transient.
- **NonlinearConstraint**: the map `z → z+z³` is strictly increasing, hence the unique real solution of the algebraic equation is `z=2*x`. The state equation then gives `x=exp(-2*t)`. Check **both** the differential state and algebraic variable, including initialization and final time.

Both CSVs contain analytic values, not output copied from a solver. For each stored reference the pass condition is `|actual-reference| ≤ 1e-5 + 1e-5*|reference|`. The solver uses its standard DASSL setup; requested points lie on its 500-interval output grid. On mismatch, the report lists contiguous **sampled** time ranges per variable (up to eight ranges, with total count). This does not assert anything about unsampled instants. The comparison reads the actual stored MAT/CSV trajectory through Omola’s strict result reader rather than formatting a separate compiler val() scripting query for each sample. On OpenModelica 1.27.1, a valid negative value such as positionX at t=1 in the rotor fixture could exceed the fixed buffer of String(..., significantDigits=17), omitting the tagged value even though the MAT result was correct. Reading the stored binary64 samples avoids this text transport failure without reducing precision or loosening tolerances. It uses finite binary64 observations, linear interpolation within the time grid, and the last stored value at an exact repeated event time. Missing variables, non-finite samples and extrapolation fail the comparison. If the absolute residual overflows, it reports an unavailable comparison instead of serializing a nonnumeric maximum or treating it as a match.

## MultiBody reference (MSL 4.1.0)

The separate manifest `multibody.toml` requires the installed Modelica Standard Library 4.1.0. Run `cargo run -p omola -- compat run --manifest tests/compat/numerical/multibody.toml --format json`. It checks a torque-free rigid rotor joined to the world about the positive Z axis, with a 0.4 m rigid arm to the center of mass. There is no gravity or driving torque. Its fixed initial angle and speed are 0.2 rad and 1.5 rad/s. Hence theta(t)=0.2+1.5t and omega=1.5, with center position (0.4 cos(theta), 0.4 sin(theta), 0) and velocity (-0.6 sin(theta), 0.6 cos(theta), 0). Golden values are calculated from these independent formulas, not copied from a simulator. Nine samples span initialization through 5 s (more than one full rotation); all seven variables must satisfy the same predeclared absolute/relative tolerance as above. The report separates the optional manifest `requested_solver` from the backend-observed `solver` (null when not measured); a failed or skipped launch never claims the requested method was used. The Linux integration test checks 63 comparisons, the backend-reported DASSL method, wrong-library rejection, and failure intervals after a 0.1 rad perturbation of the model's initial angle. This demonstrates one MSL assembly and does not establish native Dymola or general MultiBody equivalence.

The version-wide inventory, quantitative event times, failure reasons during initialization and native Dymola comparisons remain distinct from these numerical cases.

## Timed discrete events with a continuous state (#192, scoped child)

`TimedClock.mo` has no library dependency. Its integer counter increments at
four scheduled events (0.125, 0.375, 0.625, 0.875 s), while the continuous
state solves `der(x)=1+ticks`, starting at zero. The independent analytic
reference is `x(t)=t+Σ max(0,t-e)` over those four event times `e`.
At t=1 the counter is 4 and x=3. The ordinary output interval is 0.25 s:
none of the four events is an ordinary output point.

`cargo test -p omola --test numerical_compat -- --ignored --exact --nocapture timed_discrete_clock_events_and_continuous_integral_match_analytic_trace`
requires OpenModelica 1.27.1. The existing Linux native numerical CI job runs
all ignored tests in this target, including this one. The test calls the actual
CLI twice (CSV and MAT), verifies the exact backend version and reported DASSL
method (requested solver tolerance 1e-10), validates ownership of the published
result and sidecar, and compares every stored row to the independent formula.

The predeclared pass conditions are exact initial/terminal and all five regular
output times, finite nondecreasing stored timestamps, exact integer counter
values outside the event neighborhoods, both pre/post values at each event
within absolute time error 1e-8 s, no other counter values, and continuous
state residual `|error| ≤ 1e-8 + 1e-8*|reference|` at every stored row.
Omola's public `sample_at` contract defines Before/After as first/last at
an exact repeated timestamp. Each event must therefore have pre→post order,
including equal-time rows; repeated same-side records are allowed, reversals
are not. This is an Omola API requirement, not a claim about every simulator's
format. Missing sides fail rather than being interpolated. Query both public
sides at every exactly repeated event with both states, and require at least
one such measured event per native format; distinct timestamps within the time
tolerance are checked as stored samples, never interpolated to fabricate an
event-side observation. The first failing sample reports its
variable/time/observed/reference, or the missing event-side time window. A
passing run reports stored row count, measured pre/post time ranges, number
of exact event-side queries, maximum event/state absolute errors and terminal
value. The unit oracle rejects missing event/grid/terminal samples, shifted
events, unexpected tick values, reversed or multiple event transitions,
invalid time order, nonfinite values and wrong continuous/terminal state,
while accepting same-side duplicate rows. Separate synthetic CSV and
Omola-written MAT reader controls confirm both actual public sides at all four
exact event times and the distinct abscissa representations; they are not
native compiler observations.

This adds an independent analytic timed-event regression, not proof of native
Dymola parity, other event mechanisms, every solver or all D12 requirements.
A local test with no OMC can validate only the oracle, not actual compiler
conformance; the required pinned-native CI result is the measurement.
