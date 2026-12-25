#!/bin/sh
# Development stand-in for `omc`, for exercising omola-gui WITHOUT OpenModelica.
# It never compiles or simulates anything: it copies a prepared MAT file.
# Results produced through it are NOT evidence of Modelica or Dymola compatibility.
#
# Usage:
#   cargo run -p omola-gui --example demo_mat -- target/demo_res.mat
#   OMOLA_FAKE_MAT="$PWD/target/demo_res.mat" OMOLA_OMC="$PWD/scripts/fake-omc.sh" \
#     cargo run -p omola-gui -- examples/BouncingBall.mo
#
# Optional: OMOLA_FAKE_FAIL=1 makes every check/simulation report an OMC error.
set -eu
if [ "${1:-}" = "--version" ]; then
  echo "OpenModelica v1.27.1 (FAKE omc for GUI development)"
  exit 0
fi
script="${1:?expected a .mos script path}"
if [ "${OMOLA_FAKE_FAIL:-}" = "1" ]; then
  echo "Error: injected failure from scripts/fake-omc.sh"
  exit 0
fi
if grep -q "checkModel" "$script"; then
  printf 'OMOLA_BEGIN check\nCheck of model completed successfully (fake).\nOMOLA_END check\n'
  exit 0
fi
if ! grep -q "simulate(" "$script"; then
  # Library and documentation queries: report nothing (libraries show as unavailable).
  exit 0
fi
: "${OMOLA_FAKE_MAT:?set OMOLA_FAKE_MAT to a MAT file (see header)}"
prefix=$(sed -n 's/.*fileNamePrefix="\([^"]*\)".*/\1/p' "$script")
test -n "$prefix"
result="${prefix}_res.mat"
cp "$OMOLA_FAKE_MAT" "$result"
printf 'record SimulationResult\n    resultFile = "%s"\nend SimulationResult;\n' "$result"
