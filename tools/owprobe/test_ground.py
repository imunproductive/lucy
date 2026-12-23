"""The props that break in the scenario check's geometry. Run with
    python -m unittest discover -s tools/owprobe -t . -p "test_*.py"
"""
import json
import tempfile
import unittest
from pathlib import Path

import numpy as np

from .ground import breakables


def triangle(height, **part):
    """A shape of one triangle at a height, its record's mask 0x1FDF."""
    return {"kind": "mesh", "mask": 0x1FDF, "category": 0x80,
            "vertices": [[0, height, 0], [1, height, 0], [0, height, 1]],
            "triangles": [[0, 1, 2, -1, -1, -1, 0x1FDF, 0, 0]], **part}


class Breakables(unittest.TestCase):
    def heights(self, **placed):
        """The heights and masks of the shapes of a prop at (10, 20, 30), turned half round, twice as large."""
        prop = {"client_id": 1, "client_only": False, "broken": False, "model": "one", "position": [10, 20, 30],
                "rotation": [0, 1, 0, 0], "scale": [2, 2, 2], **placed}
        parts = [triangle(1), triangle(2, stands="always"), triangle(3, stands="once_broken"),
                 triangle(4, category=0x100), triangle(5, mask=0x40)]
        catalog = {"maps": {"0x0800000000000688": [prop, {**prop, "model": "none"}]},
                   "models": {"one": {"parts": parts}, "none": {}}}
        with tempfile.TemporaryDirectory() as pack:
            (Path(pack) / "data").mkdir()
            (Path(pack) / "data" / "game_map_breakables_174.json").write_text(json.dumps(catalog), "utf-8")
            shapes = breakables(Path(pack) / "collision", 0x688)
        for points, _ in shapes:
            np.testing.assert_allclose(points[0, :, ::2], [[10, 30], [8, 30], [10, 28]], atol=1e-9)
        return [(float(points[0, 0, 1]), int(masks[0])) for points, masks in shapes]

    def test_a_match_starts_with_the_props_whole(self):
        # 20 + 2 * height; the shape for once it broke and the loose body (0x100) are not there.
        self.assertEqual(self.heights(), [(22, 0x1FDF), (24, 0x1FDF), (30, 0x40)])

    def test_a_prop_placed_broken_starts_so(self):
        self.assertEqual(self.heights(broken=True), [(24, 0x1FDF), (26, 0x1FDF)])

    def test_each_clients_own_and_the_servers_are_left_out(self):
        self.assertEqual(self.heights(client_only=True), [])
        self.assertEqual(self.heights(client_id=0), [])


if __name__ == "__main__":
    unittest.main()
