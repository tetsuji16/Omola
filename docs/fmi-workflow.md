# FMI workflow

Omola delegates FMU creation and experimental import to the separately installed OpenModelica Compiler. The current `fmi capabilities` output is a documentation profile pinned to OMC 1.27.1, not a live probe. OpenModelica's [1.27.1 FMI guide](https://openmodelica.org/doc/OpenModelicaUsersGuide/1.27/fmitlm.html) documents `buildModelFMU`, FMI 1.0 Model Exchange, and FMI 2.0.4 Model Exchange/Co-Simulation. The selector passed to OMC is `1.0` for FMI 1.0 ME and `2.0` for FMI 2.0 ME/CS. For a different installed OMC version the command warns that its capabilities were not probed.

`fmi export` validates the source/class, version selector, interface type, and output extension, calls `buildModelFMU` in a temporary OMC working directory, and validates the generated archive in an owned staging directory beside its destination. The file-name prefix uses Modelica/C-identifier-safe characters because OMC otherwise can generate mismatched C and header names. A ZIP archive must have an unambiguous single-volume central-directory entry sequence ending at its ordinary or ZIP64 footer (no interposed or trailing records, entry disk zero, matching local headers, valid 32/64-bit data descriptors when declared, and non-overlapping entry spans) and contain `modelDescription.xml`, a `binaries/` entry, an FMI version, model name, and version-appropriate interface declaration in well-formed XML without a DTD. For FMI 2.0 and 3.0 structural validation, this means a direct unqualified Model Exchange or Co-Simulation element. For FMI 1.0 Model Exchange, the [FMI 1.0 ME schema](https://fmi-standard.org/assets/releases/FMI_for_ModelExchange_v1.0.pdf#page=28) uses root `modelIdentifier` instead of a direct `ModelExchange` element. An [FMI 1.0 CS](https://fmi-standard.org/assets/releases/FMI_for_CoSimulation_v1.0.pdf#page=34) `Implementation` declaration is explicitly unsupported, as are FMI 2.0 interface elements in a 1.0 description. The declared FMI version and exact interface set must match the request. The adjacent JSON metadata sidecar records source, class, requested FMI version/type, OMC version, host platform, and export time.

Both destination paths must be absent. The archive and metadata are fully prepared before publishing with no-replace hard links, metadata first and the archive last. Compiler or validation failures publish neither. The two paths do not form a filesystem-wide atomic transaction: if an external writer creates the archive during publication, Omola reports the partial sidecar and does not remove either final path. Use a fresh output directory on a filesystem supporting hard links; inspect any reported partial publication before retrying. This validates declared identity and basic structure, not FMU execution or conformance.

`fmi import --file FILE.fmu --output-dir NEW_DIRECTORY` accepts FMI 2.0 Model Exchange FMUs and calls OMC `importFMU` with the `--allowNonStandardModelica=reinitInAlgorithms` flag. It requires a new output directory, records the generated Modelica wrapper path and import limitations, and preserves OMC's generated files. Import remains experimental; this command does not simulate the imported wrapper or check numerical equivalence. FMI 2.0 Co-Simulation and FMI 1.0 are rejected by this import path.

`fmi validate FILE.fmu` checks archive structure and basic metadata only. It does not run the FMU, prove FMI conformance, compare numerical behavior, or establish Dymola parity.

The pinned Linux and Windows OMC CI run `fmi1_model_exchange_real_translation_produces_a_legacy_description` in the `dependent_translation` integration test target. It exports an original scalar ME model with the real compiler, checks the actual FMI 1.0 XML declaration and sidecar, and invokes static validation without loading or executing the exported library.

The Linux-only `fmi2_cs_external_master` integration test is separate from the product validator. It exports its own scalar Co-Simulation fixture with the pinned compiler, builds a small independent POSIX C test master against the installed FMI2 ABI header, and runs only that newly generated binary in a bounded child test process. It checks five exact communication points against the analytic solution `x=2+3t` and a direct simulation. This is not a general FMU runner, native Dymola parity or complete FMI conformance.

On the pinned development container, the verified commands are:

```sh
cargo run -p omola -- fmi capabilities
cargo run -p omola -- fmi export --model examples/BouncingBall.mo --class BouncingBall --version 2.0 --type cs --output target/BouncingBall.fmu
cargo run -p omola -- fmi validate target/BouncingBall.fmu
cargo run -p omola -- fmi export --model examples/BouncingBall.mo --class BouncingBall --version 2.0 --type me --output target/BouncingBallME.fmu
cargo run -p omola -- fmi import --file target/BouncingBallME.fmu --output-dir target/BouncingBall-import
```

`BouncingBall` is an original Omola MIT-licensed model. The exported artifact is built locally from the installed OMC; no FMU binary is committed to the repository.
