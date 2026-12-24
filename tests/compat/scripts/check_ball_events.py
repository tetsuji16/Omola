"""Independent analytic oracle for examples/BouncingBall.mo (SI units)."""
import csv
import math
from itertools import groupby
import sys


def check(rows):
    # Fixed independently of solver output: free fall, instantaneous restitution.
    gravity, restitution, stop = 9.81, 0.7, 1.75
    speed = math.sqrt(2 * gravity)
    impact = speed / gravity
    expected = []
    while impact < stop:
        expected.append((impact, -speed, restitution * speed))
        speed *= restitution
        impact += 2 * speed / gravity

    def near(value, reference, tolerance):
        if not math.isclose(value, reference, rel_tol=0, abs_tol=tolerance):
            raise ValueError(f"expected {reference} +/- {tolerance}, got {value}")

    if not rows or any(not all(map(math.isfinite, row)) for row in rows):
        raise ValueError("empty or non-finite output")
    for actual, reference in zip(rows[0], (0., 1., 0.)):
        near(actual, reference, 1e-8)
    transitions = []
    if any(b[0] < a[0] for a, b in zip(rows, rows[1:])):
        raise ValueError("decreasing time")
    # OMC can repeat event or output rows. Allow repetition within the
    # numerical tolerance, but not an unphysical discontinuity or a
    # third state at an impact. Keep the first representative of each
    # state (not the preceding row, which would allow gradual drift).
    for t, group in groupby(rows, key=lambda row: row[0]):
        states = []
        for _, height, velocity in group:
            if (not states or
                    abs(height - states[-1][0]) > 2e-5 or
                    abs(velocity - states[-1][1]) > 3e-4):
                states.append((height, velocity))
        if len(states) == 1:
            continue
        if len(states) != 2 or not states[0][1] < 0 < states[1][1]:
            raise ValueError(f"unexpected same-time state change at t={t}: {states}")
        (h0, v0), (h1, v1) = states
        near(h0, 0, 2e-5)
        near(h1, 0, 2e-5)
        transitions.append((t, v0, v1))
    if len(transitions) != len(expected):
        raise ValueError(f"expected {len(expected)} impacts, got {len(transitions)}")
    for measured, reference in zip(transitions, expected):
        for actual, wanted, tolerance in zip(measured, reference, (2e-5, 3e-4, 3e-4)):
            near(actual, wanted, tolerance)
    last_t, _, upward = expected[-1]
    dt = stop - last_t
    for actual, wanted, tolerance in zip(
        rows[-1], (stop, upward * dt - gravity * dt**2 / 2, upward - gravity * dt),
        (1e-10, 2e-4, 3e-4)
    ):
        near(actual, wanted, tolerance)


if __name__ == "__main__":
    with open(sys.argv[1], newline="", encoding="utf-8") as source:
        check([tuple(float(row[name]) for name in ("time", "height", "velocity"))
               for row in csv.DictReader(source)])
