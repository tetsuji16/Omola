# Linearization

`omola linearize --model FILE.mo --class Modelica.Class [--time SECONDS] [--output DIR]` linearizes a model with OpenModelica's `linearize` and reports the state-space form

```
der(x) = A*x + B*u
     y = C*x + D*u
```

OMC simulates the model from 0 to `--time` (default 0, the initial values), linearizes it there and writes the linear model into the output directory. OMC 1.27.1 names the file `linearized_model.mo`; other OMC versions use `linear_<Class>.mo` (dots in a qualified class name become underscores), and Omola reads whichever is there. Omola reads `n`, `m`, `p` and the `A`, `B`, `C` and `D` parameters from that file and prints them as `[a, b; c, d]`, together with the state, input and output names OMC lists (`Real 'x_height' = x[1];`). Omola also reports the operating-point vectors `x0` and `u0` from that artifact in the same state and input order. A missing declaration is reported as unavailable, never as a zero vector; `[]` means the compiler explicitly declared a zero-length vector. The generated numeric literal, `zeros` and `fill` forms are supported, and a malformed, nonfinite or dimension-inconsistent operating point causes rejection before publication. Omola validates unique dimension and matrix declarations, ignores comment and quoted-description contents, and accepts only finite literal matrices or explicitly shaped `zeros` and `fill` forms. Names are read only from genuine direct aliases in the same declarations, retaining quoted identifier spelling. Invalid, nonliteral, duplicate or out-of-range direct alias indices are rejected; incomplete names are unavailable instead of guessing. The generated-artifact reader is not a general Modelica evaluator. Its allocation budget limits the sum of state/input/output dimensions, total dense matrix entries, and total row vectors each to one million; excessive or overflowing dimensions fail before allocating matrices. Omola does not infer missing values, units, an equilibrium, or a frequency response. The file is kept, so it can be loaded and simulated as an ordinary model. Omola runs the compiler in a private scratch directory, parses the model from that invocation, and publishes only the generated linear model. It never deletes or overwrites an existing file in the output directory. If the generated filename already exists, choose a different output directory (or deliberately move the old result yourself). Publication is atomic and requires hard-link support on the destination filesystem; unsupported filesystems report an error rather than risking a partial output. Failed compilation, parsing or publication leaves previous models untouched.

Example for `tests/compat/fixtures/FirstOrder.mo` (`der(x) = -x`):

```
$ omola linearize --model tests/compat/fixtures/FirstOrder.mo --class FirstOrder --output target/linearize
OpenModelica 1.27.1 ...
Linearization: succeeded at time 0
States (n=1): x
Inputs (m=0): (none)
Outputs (p=0): (none)
x0 (n=1) = [1]
u0 (m=0) = []
A (1x1) = [-1]
...
```

Measured behaviour: the `omc-integration` job runs this command on the fixture above and on `examples/BouncingBall.mo` at 0.1 s with OMC 1.27.1, prints the generated `linear_*.mo` files in its log, and the `first-order-linearize` compatibility fixture checks that `A = [-1]` within 1e-6. If OMC writes no linear model file, the command fails and lists the model, script and result files OMC did write.

## Dymola `linearizeModel`

`omola bridge call --function Dymola.linearizeModel --model FILE.mo --class Modelica.Class [--time SECONDS] [--output DIR]` maps to the command above. Dymola's `startTime`, `stopTime`, `method`, `tolerance` and `resultFile` arguments are refused with a diagnostic: OMC's `linearize` is a different procedure, and Omola does not write Dymola's `dslin.mat`. Inputs and outputs are the model's top-level `input` and `output` connectors, as in OMC.


OpenModelica's [1.27.1 code-generation template](https://github.com/OpenModelica/OpenModelica/blob/v1.27.1/OMCompiler/Compiler/Template/CodegenC.tpl#L5293-L5300) declares the two operating vectors in the generated Modelica artifact. The [OpenModelica scripting documentation](https://build.openmodelica.org/Documentation/OpenModelica.Scripting.linearize.html) describes evaluation at the requested stop time. The operating point of a transient model need not be an equilibrium. The existing real OMC numerical integration target includes an analytic first-order decay check at initialization and nonzero time. This records Omola/OpenModelica behavior only; native Dymola operating-point, eigenvalue and frequency-response equivalence remain unmeasured.
