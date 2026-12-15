# MSL examples

`omola compat msl-examples` measures how much of the Modelica Standard Library's example
set runs through Omola's OpenModelica backend. Dymola users usually try these examples
first, so the count says more than the hand-picked fixtures in `tests/compat`.

## What runs

OMC lists every class of MSL 4.1.0 that is inside a package named `Examples`, has an
`experiment` annotation and is not partial. The list is made by OMC at run time and is not
kept in the repository.

Each class runs in its own OMC process: load MSL 4.1.0, `checkModel`, then `simulate` with
the settings of its `experiment` annotation. The class passes when both succeed.

- **fail**: the stage that failed (`load`, `check`, `simulate`, `timeout` or `omc`) and the
  first error line OMC printed are recorded. A class that runs longer than the timeout
  (120 seconds by default) is stopped and recorded as `timeout`. A failure never stops
  the other classes.
- **skip**: a class that was not started because `--budget-minutes` ran out.

```sh
omc tests/compat/install-msl.mos
omola compat msl-examples --format markdown --output-dir target/msl-examples
omola compat msl-examples --filter "^Modelica[.]Electrical[.]" --jobs 2
```

Options: `--filter REGEX` (classes whose full name matches), `--format json|markdown`
(standard output, Markdown by default), `--output-dir DIR` (writes both
`msl-examples.json` and `msl-examples.md`), `--timeout SECONDS`, `--jobs N` (classes run
in parallel, default up to 4), `--limit N` and `--budget-minutes N`. Failing examples are
counted in the report and do not make the command fail; a broken run (OMC missing, MSL
not installed) does.

## In CI

- The **MSL examples** workflow runs every example weekly and on demand
  (`workflow_dispatch`, with an optional filter). The JSON and Markdown reports are the
  `msl-examples` artifact, and the Markdown is shown in the run summary.
- The pull-request OMC job runs two examples (`Modelica.Blocks.Examples.PID_Controller`
  and `Modelica.Blocks.Examples.Filter`) to keep the command working.

## Latest full run

The workflow's run on 2026-12-15 (OpenModelica 1.27.1, MSL 4.1.0, 4 jobs, 120-second
timeout) listed 534 examples: **523 passed (97.9%)**, 11 failed and none was skipped.

- Timeout: `Electrical.Machines.Examples.InductionMachines.IMC_YDarc`,
  `Electrical.PowerConverters.Examples.ACAC.SoftStarter` and
  `Electrical.PowerConverters.Examples.ACDC.RectifierBridge2mPulse.ThyristorBridge2mPulse_DC_Drive`.
- Simulation failed: `Electrical.Machines.Examples.InductionMachines.IMC_DCBraking`,
  `Electrical.Machines.Examples.InductionMachines.IMC_InverterDrive`,
  `Electrical.Spice3.Examples.Spice3BenchmarkDifferentialPair`,
  `Electrical.Spice3.Examples.Spice3BenchmarkFourBitBinaryAdder`,
  `Fluid.Examples.HeatExchanger.HeatExchangerSimulation`, `Fluid.Examples.HeatingSystem`,
  `Media.Examples.SolveOneNonlinearEquation.InverseIncompressible_sh_T` and
  `StateGraph.Examples.ControlledTanks`.

No example failed at `load` or `check`. The weekly run's report is the current number.

A pass means that OpenModelica checks and simulates the example. It says nothing about
whether the results match Dymola's.
