# Dymola scripting bridge inventory

This is a small, versioned-by-repository inventory of observed mappings, not a Dymola API reimplementation. No user-authorized Dymola scripts were supplied for this task, so the inventory is based on the published documentation linked below. `omola bridge inventory` emits the current function counts as JSON or Markdown. `omola bridge call` accepts only the explicitly listed function names and returns a capability-specific error for unavailable functions or parameters.

| Dymola function | Mapping | Omola operation | Fixture evidence | Limitation |
| --- | --- | --- | --- | --- |
| `simulateModel` | Partial | `omola simulate --model FILE.mo --class Modelica.Class [--start-time SECONDS] [--stop-time SECONDS] [--number-of-intervals N \| --output-interval SECONDS] [--tolerance T] [--method ALGORITHM] [--parameters name=value,...] [--initial name=value,...] [--result-format mat\|csv [--variable-filter REGEX]] [--result-file NAME] [--output PREFIX]` | `bouncing-ball-simulate`, `msl-first-order-blocks` | Maps the model file, class, `startTime`, `stopTime`, `numberOfIntervals`/`outputInterval`, `tolerance`, `__Dymola_Algorithm`, parameter overrides, `initialNames`/`initialValues` (applied as OMC `-override` in the same run), `resultFormat`, `variableFilter` and `resultFile` (the file name only; the directory comes from `--output`). Values changed inside the Dymola session, such as `x.start = 2` after `translateModel`, must be passed explicitly as `--initial-names`/`--initial-values`; the session itself is not reproduced. Unsupported options such as `--log-level` fail with a parameter-specific diagnostic. |
| `translateModel` | Partial | `omola translate --model FILE.mo --class Modelica.Class --output DIRECTORY` | `bouncing-ball-translate` | Runs OMC `buildModel` and reports the generated executable and init file. `translateModel` keeps no start values: each build is a separate OMC process, so a later `x.start = ...` change must be passed to `Dymola.simulateModel` explicitly through `initialNames`/`initialValues` (`omola simulate --initial`). Dymola's in-memory translated state is not mapped. |
| `plot` | Unsupported | None | None | No interactive plotting or image export is available. |
| `getLastError` | Unsupported | None | None | Omola reports diagnostics with the operation that produced them; it has no persistent simulator session or stateful last-error query. |

## Running Dymola scripts: `omola run-script`

`omola run-script FILE.mos [--work-dir DIR]` runs a Dymola script. Dymola and OpenModelica both use the `.mos` extension, but the languages differ, so Omola parses the script itself and never passes it to OMC. The parser accepts command calls with positional and named arguments, string literals (with `\"`, `\\`, `\n`, `\t` escapes), numbers, `true`/`false`, `{...}` arrays, `//` and `/* */` comments, and `;` separators. An optional `Dymola.` prefix on a command name is accepted. A syntax error stops before anything runs and names the file and line.

The script keeps a session, as Dymola does: a working directory (the process's current directory, or `--work-dir`, created if missing), the files opened with `openModel`, and the last result file. Each command prints its Boolean result on its own line of standard output; what it wrote and any diagnostic go to standard error as `FILE:LINE: command: message`. The script stops at the first command that returns `false`, and exits with status 1. A command or argument outside the table below stops the script with `FILE:LINE: unsupported Dymola command ...`; results written before that line are kept.

| Command | Arguments mapped | Behaviour |
| --- | --- | --- |
| `cd(dir)` | `dir` | Changes the session's working directory; with no argument prints it. A missing directory returns `false`. |
| `openModel(path, mustRead, changeDirectory)` | all | Adds the file to the session. `changeDirectory=true` (the default) changes the working directory to the file's folder. The file is parsed when a later command loads it; `mustRead` has no effect because every command reloads the opened files. |
| `checkModel(problem, simulate)` | `problem`; `simulate=false` only | OMC `checkModel` after loading the opened files. |
| `translateModel(problem)` | `problem` | OMC `buildModel` in the working directory, after loading the opened files. |
| `simulateModel(problem, startTime, stopTime, numberOfIntervals, outputInterval, method, tolerance, fixedstepsize, resultFile)` plus `initialNames`, `initialValues` | all; `fixedstepsize=0` only | Same mapping as `Dymola.simulateModel` above, with Dymola's defaults (`stopTime=1`, `method="Dassl"`, `tolerance=1e-4`, `resultFile="dsres"`). Numeric modifiers in `problem`, as in `"Model(k=2)"`, become parameter overrides. The result `RESULTFILE.mat` and its run sidecar are written to the working directory and replace an earlier file of the same name, as Dymola does. |
| `exit()` | none | Ends the script successfully. |

`Modelica.*` classes, and opened files that refer to `Modelica.`, load the Modelica Standard Library 4.1.0, which must be installed for OMC. Assignments such as `Advanced.Define.DAEsolver = true` and variables are not supported. The `bouncing-ball-run-script` fixture (`tests/compat/scripts/bouncing-ball.mos`) runs every command above through OMC in the compatibility corpus and is a required release-gate fixture.

The evidence fixtures use original MIT-licensed Omola models and record observable check/simulation outcomes and result artifacts through the OpenModelica backend. A partial mapping means only the listed parameters and observations are covered; it does not imply semantic equivalence for omitted parameters or Dymola-specific extensions. No Dymola source, scripts, proprietary library, or copied manual text is included.

The inventory is based on these published Dymola documentation pages:

- [Python Interface: Quick Reference](https://help-3dexperience.aesvietnam.com/English/DbmUserMap/dbm-r-PythonInterface-QuickReference.htm) documents `simulateModel`, `translateModel`, their inputs/results, and `getLastError` behavior.
- [About the DymolaCommands Library and Use of Commands](https://help-3dexperience.aesvietnam.com/English/DbmUserMap/svefordbm-c-DymolaCommands-About.htm) separates simulator, plot, trajectory, and other command groups and documents Dymola-specific command usage.
- [JavaScript Interface](https://help-3dexperience.aesvietnam.com/English/DbmUserMap/dbm-c-JavascriptInterface.htm) describes the Dymola interface object and examples using simulation and plotting calls.

Dymola's scripting service is part of its commercial tool environment. Omola's bridge has no Dymola runtime, license, GUI, or vendor-library dependency: supported work is delegated to the separately installed OpenModelica compiler. This scope does not cover scripts requiring Dymola's session, GUI, proprietary libraries, or product-specific integrations.
