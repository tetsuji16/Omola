"""Negative controls for the D12 independent event oracle (SI units)."""
import unittest

from check_ball_events import check


# Independent rounded constants: sqrt(2h/g)*(1 + 2*sum(e**k, k=1..n)).
ROWS = [
    (0., 1., 0.),
    (0.451523641, 0., -4.429446918), (0.451523641, 0., 3.100612842),
    (1.083656738, 0., -3.100612842), (1.083656738, 0., 2.170428990),
    (1.526149906, 0., -2.170428990), (1.526149906, 0., 1.519300293),
    (1.75, 0.094311533, -0.67667),
]


class EventOracleTest(unittest.TestCase):
    def test_reference_and_mutations(self):
        check(ROWS)
        check([row for row in ROWS for _ in range(2)])
        # Ordinary repeated samples must remain a single state as well.
        check(ROWS[:1] + [(0.2, 0.8038, -1.962)] * 2 + ROWS[1:])
        for name, data in (
            ("missing second impact", ROWS[:3] + ROWS[5:]),
            ("shifted second impact", ROWS[:3] + [(t + .001, h, v) for t, h, v in ROWS[3:5]] + ROWS[5:]),
            ("wrong incoming velocity", ROWS[:3] + [(ROWS[3][0], 0., -3.0)] + ROWS[4:]),
            ("wrong outgoing velocity", ROWS[:4] + [(ROWS[4][0], 0., 2.0)] + ROWS[5:]),
            ("wrong impact height", ROWS[:2] + [(ROWS[2][0], 0.1, ROWS[2][2])] + ROWS[3:]),
            ("wrong terminal state", ROWS[:-1] + [(1.75, 0., 0.)]),
            ("discontinuous initial duplicate", ROWS[:1] + [(0., 1., 2.)] + ROWS[1:]),
            ("discontinuous final duplicate", ROWS[:-1] + [(1.75, 99., -3.)] + ROWS[-1:]),
            ("extra impact state", ROWS[:2] + [(ROWS[2][0], 0., -0.5)] + ROWS[2:]),
            ("impact reversal", ROWS[:3] + [ROWS[1], ROWS[2]] + ROWS[3:]),
            ("ordinary same-time state change", ROWS[:1] + [(0.2, 0.8038, -1.962), (0.2, 0.8038, -1.8)] + ROWS[1:]),
            ("wrong initial state", [(0., 2., 0.)] + ROWS[1:]),
            ("non-finite sample", ROWS[:1] + [(0.1, float("nan"), -0.981)] + ROWS[1:]),
        ):
            with self.subTest(name=name), self.assertRaises(ValueError):
                check(data)
