# Modelica-Compliance

The Modelica Association's [Modelica-Compliance](https://github.com/modelica/Modelica-Compliance)
suite holds small test models for the language specification. Each one is marked
`__ModelicaAssociation(TestCase(shouldPass = true))` when a tool must accept it, or
`shouldPass = false` when a tool must reject it.

`omola compat modelica-compliance` runs one category of it with OpenModelica:

```sh
git clone https://github.com/modelica/Modelica-Compliance.git
git -C Modelica-Compliance checkout 9734eb101c1adf3bc59ee2ec999e53fffbc13f4b
omola compat modelica-compliance --library Modelica-Compliance/ModelicaCompliance \
  --category Connections.Declarations --format markdown
```

Each test class runs in its own OMC process (`loadFile` of the suite, then `checkModel`)
with a 60-second timeout. A test is **as expected** when `checkModel` succeeds for
`shouldPass = true`, or fails for `shouldPass = false`. A load failure, a timeout or an OMC
crash never counts as as expected. The report lists every test that is not as expected
with OMC's first error line. `--library` can be replaced by the `OMOLA_MODELICA_COMPLIANCE`
environment variable; relative paths in either form are resolved from the calling
working directory, not the private OMC working directory. `--category` may be given
more than once.

## In the corpus and the release gate

The corpus fixture `modelica-compliance-connections-declarations` runs the
`Connections.Declarations` category (specification sections 9.1 and 9.2). It passes when at
most `compliance_max_fail` tests are not as expected; the limit was set from the first
measured run, so the gate catches a regression without claiming full compliance.

The first run, with OpenModelica 1.27.1 on 2026-12-15, had 12 of the 16 tests as expected.
OMC accepted four tests that must be rejected: `OperatorRecordMissingAddition`,
`OperatorRecordMissingNegation`, `OperatorRecordMissingZero` and `UnconnectedInsideFlow`.
The limit is therefore 4. Without a
checkout (`OMOLA_MODELICA_COMPLIANCE` unset) the fixture is skipped. CI checks the suite out
at the pinned commit; it is under the Modelica License 2 and is not copied into this
repository. The pull-request OMC job also uploads the category report.

Other categories are not part of the gate yet.

`checkModel` measures whether OpenModelica accepts or rejects a model. It says nothing
about Dymola's behaviour on the same test.
